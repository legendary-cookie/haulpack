use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};

use crate::ets2::hashfs::is_valid_sha256_fingerprint;
use crate::ets2::mod_scanner::workshop_id_to_package_id;
use crate::ets2::sii_parser::parse_profile_sii;
use crate::types::{
    ConvoyReadiness, DuplicateRowConflict, GameId, IdentityConflict, ModInfo, Modpack, ModpackItem,
    ShareImportPreview, ShareParsedItem,
};

const MAX_SHARE_DECODE_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_SHARE_ITEMS: usize = 5_000;

#[derive(Serialize, Deserialize)]
struct CompactShareItem {
    p: String,
    d: String,
    e: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    w: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    v: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    o: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    f: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct CompactSharePayload {
    v: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gid: Option<GameId>,
    n: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    g: Option<String>,
    m: Vec<CompactShareItem>,
}

fn parse_workshop_numeric_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    trimmed.parse::<u64>().ok().map(|n| n.to_string())
}

pub(crate) fn package_id_to_workshop_id(package_id: &str) -> Option<String> {
    let lower = package_id.trim().to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix("mod_workshop_package.") {
        if hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return u64::from_str_radix(hex, 16).ok().map(|n| n.to_string());
        }
    }
    if let Some(rest) = lower.strip_prefix("steam_workshop_id:") {
        return parse_workshop_numeric_id(rest);
    }
    None
}

/// Normalizes a package identifier string into a canonical lowercase comparison key:
/// - `steam_workshop_id:<dec>` (any case) -> `mod_workshop_package.<16-hex>` (lowercase)
/// - `mod_workshop_package.<16-hex>` (any case) -> `mod_workshop_package.<16-hex>` (lowercase)
/// - any other non-empty string -> trimmed ASCII lowercase
pub(crate) fn normalize_package_identifier(raw: &str) -> Option<String> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if let Some(rest) = lower.strip_prefix("steam_workshop_id:") {
        if let Some(ws) = parse_workshop_numeric_id(rest) {
            if let Some(pkg) = workshop_id_to_package_id(&ws) {
                return Some(pkg.to_ascii_lowercase());
            }
        }
    }
    if let Some(hex) = lower.strip_prefix("mod_workshop_package.") {
        if hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(format!("mod_workshop_package.{hex}"));
        }
    }
    Some(lower)
}

/// Produces the canonical package ID used when materializing an imported item:
/// prefers matched local mod ID, then normalizes Workshop aliases (`steam_workshop_id:`,
/// mixed-case `mod_workshop_package.<hex>`, or bare `workshop_id`) to ETS2's
/// `mod_workshop_package.<16-HEX>` form unless explicit `package_id` contradicts `workshop_id`.
pub(crate) fn canonical_materialized_package_id(
    package_id: Option<&str>,
    workshop_id: Option<&str>,
    matched_package_id: Option<&str>,
) -> Option<String> {
    if let Some(m) = matched_package_id.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(m.to_string());
    }
    if let Some(pkg) = package_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(ws_from_pkg) = package_id_to_workshop_id(pkg) {
            if let Some(canon) = workshop_id_to_package_id(&ws_from_pkg) {
                return Some(canon);
            }
        }
        return Some(pkg.to_string());
    }
    if let Some(ws) = workshop_id.and_then(parse_workshop_numeric_id) {
        if let Some(canon) = workshop_id_to_package_id(&ws) {
            return Some(canon);
        }
    }
    None
}

/// Checks whether an item's `package_id` and `workshop_id` metadata contradict each other.
pub(crate) fn check_identity_conflict(
    row: usize,
    package_id: Option<&str>,
    workshop_id: Option<&str>,
    matched_mod: Option<&ModInfo>,
) -> Option<IdentityConflict> {
    let ws_raw = workshop_id.map(str::trim).filter(|s| !s.is_empty())?;
    let Some(ws_norm) = parse_workshop_numeric_id(ws_raw) else {
        return Some(IdentityConflict {
            row,
            package_id: package_id.unwrap_or_default().trim().to_string(),
            workshop_id: ws_raw.to_string(),
            reason: format!("Invalid workshopId '{ws_raw}' (expected numeric Steam Workshop ID)"),
        });
    };
    let pkg_raw = package_id.map(str::trim).filter(|s| !s.is_empty())?;
    let ws_pkg = workshop_id_to_package_id(&ws_norm)?.to_ascii_lowercase();
    let pkg_norm = normalize_package_identifier(pkg_raw)?;
    if pkg_norm == ws_pkg {
        return None;
    }
    if let Some(m) = matched_mod {
        if m.package_id.eq_ignore_ascii_case(pkg_raw)
            && m.workshop_id.as_deref() == Some(ws_norm.as_str())
        {
            return None;
        }
    }
    Some(IdentityConflict {
        row,
        package_id: pkg_raw.to_string(),
        workshop_id: ws_norm,
        reason: format!(
            "packageId '{pkg_raw}' contradicts workshopId '{ws_raw}' (expected {ws_pkg})"
        ),
    })
}

/// Collects every normalized canonical identity key associated with an item (matched local mod ID,
/// normalized explicit `package_id`, and resolved `workshop_id` hex key) so neither alias variants
/// nor contradictory metadata can hide duplicate enabled rows.
pub(crate) fn canonical_package_keys(
    package_id: Option<&str>,
    workshop_id: Option<&str>,
    matched_package_id: Option<&str>,
) -> Vec<String> {
    let mut keys = Vec::with_capacity(3);
    let mut push_unique = |k: String| {
        if !keys.contains(&k) {
            keys.push(k);
        }
    };
    if let Some(m) = matched_package_id.and_then(normalize_package_identifier) {
        push_unique(m);
    }
    if let Some(pkg) = package_id.and_then(normalize_package_identifier) {
        push_unique(pkg);
    }
    if let Some(ws) = workshop_id.and_then(parse_workshop_numeric_id) {
        if let Some(pkg) = workshop_id_to_package_id(&ws) {
            push_unique(pkg.to_ascii_lowercase());
        }
    }
    keys
}

/// Formats a list of 1-based conflict row indices in bounded O(max_shown) time/space.
pub(crate) fn format_conflict_rows_summary(rows: &[usize], max_shown: usize) -> String {
    let cap = max_shown.max(1);
    if rows.len() <= cap {
        rows.iter()
            .map(|r| format!("#{r}"))
            .collect::<Vec<_>>()
            .join(", ")
    } else {
        let head = rows
            .iter()
            .take(cap)
            .map(|r| format!("#{r}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!("{head} (+{} more)", rows.len() - cap)
    }
}

/// Clones only the lightweight fields of `ModInfo` required by share previews and verification,
/// dropping heavy manifest fields (`description`, `categories`, `compatible_versions`,
/// `dlc_dependencies`, `author`) to prevent memory amplification on large packs.
fn clone_mod_for_preview(m: &ModInfo) -> ModInfo {
    ModInfo {
        package_id: m.package_id.clone(),
        display_name: m.display_name.clone(),
        author: String::new(),
        version: m.version.clone(),
        categories: Vec::new(),
        compatible_versions: Vec::new(),
        description: String::new(),
        source: m.source.clone(),
        workshop_id: m.workshop_id.clone(),
        workshop_url: None,
        file_path: m.file_path.clone(),
        has_icon: m.has_icon,
        icon_rel_path: None,
        archive_type: m.archive_type.clone(),
        size_bytes: m.size_bytes,
        modified_at: String::new(),
        local_mtime_secs: m.local_mtime_secs,
        mp_optional: m.mp_optional,
        workshop_updated_at: m.workshop_updated_at,
        content_fingerprint: m.content_fingerprint.clone(),
        dlc_dependencies: Vec::new(),
    }
}

/// Parses an explicit JSON `workshopId` field, supporting string and unsigned 64-bit integer
/// representations while preserving unsupported/invalid values (negative, fractional, overflow,
/// boolean, array, object) as raw strings so identity validation rejects them instead of dropping them.
fn parse_json_workshop_id_field(entry: &serde_json::Value) -> Option<String> {
    let val = entry.get("workshopId")?;
    match val {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        serde_json::Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                Some(u.to_string())
            } else {
                Some(n.to_string())
            }
        }
        other => Some(other.to_string()),
    }
}

pub fn export_share_code(
    pack: &Modpack,
    mods_by_id: &HashMap<String, ModInfo>,
) -> Result<String, String> {
    if pack.items.len() > MAX_SHARE_ITEMS {
        return Err(format!(
            "Modpack has {} items, exceeding the maximum shareable limit of {MAX_SHARE_ITEMS} items.",
            pack.items.len()
        ));
    }
    let payload = CompactSharePayload {
        v: 1,
        gid: Some(pack.game),
        n: pack.name.clone(),
        g: pack.game_version.clone(),
        m: pack
            .items
            .iter()
            .map(|item| {
                let info = mods_by_id.get(&item.package_id);
                let version = info
                    .map(|m| m.version.clone())
                    .or_else(|| item.version.clone())
                    .filter(|s| !s.trim().is_empty());
                let mp_optional = info.and_then(|m| m.mp_optional);
                let fingerprint = info.and_then(|m| m.content_fingerprint.clone());
                CompactShareItem {
                    p: item.package_id.clone(),
                    d: item.display_name.clone(),
                    e: if item.enabled { 1 } else { 0 },
                    w: item.workshop_id.clone(),
                    v: version,
                    o: mp_optional,
                    f: fingerprint,
                }
            })
            .collect(),
    };
    let json = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    if json.len() as u64 > MAX_SHARE_DECODE_BYTES {
        return Err("Modpack share payload exceeds the 2 MiB maximum share code size.".to_string());
    }
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&json).map_err(|e| e.to_string())?;
    let compressed = encoder.finish().map_err(|e| e.to_string())?;
    Ok(format!("HAULPACK1:{}", URL_SAFE_NO_PAD.encode(compressed)))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShareJsonItem<'a> {
    package_id: &'a str,
    display_name: &'a str,
    enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: &'a Option<crate::types::ModSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    workshop_id: &'a Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: &'a Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mp_optional: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShareJsonExport<'a> {
    id: &'a str,
    game: GameId,
    name: &'a str,
    description: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    game_version: &'a Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_profile_id: &'a Option<String>,
    created_at: &'a str,
    updated_at: &'a str,
    items: Vec<ShareJsonItem<'a>>,
}

pub fn export_share_json(
    pack: &Modpack,
    mods_by_id: &HashMap<String, ModInfo>,
) -> Result<String, String> {
    if pack.items.len() > MAX_SHARE_ITEMS {
        return Err(format!(
            "Modpack has {} items, exceeding the maximum shareable limit of {MAX_SHARE_ITEMS} items.",
            pack.items.len()
        ));
    }
    let items: Vec<ShareJsonItem<'_>> = pack
        .items
        .iter()
        .map(|item| {
            let info = mods_by_id.get(&item.package_id);
            let version = info
                .map(|m| m.version.clone())
                .or_else(|| item.version.clone())
                .filter(|s| !s.trim().is_empty());
            ShareJsonItem {
                package_id: &item.package_id,
                display_name: &item.display_name,
                enabled: item.enabled,
                source: &item.source,
                workshop_id: &item.workshop_id,
                version,
                note: &item.note,
                content_fingerprint: info.and_then(|m| m.content_fingerprint.clone()),
                mp_optional: info.and_then(|m| m.mp_optional),
            }
        })
        .collect();
    let payload = ShareJsonExport {
        id: &pack.id,
        game: pack.game,
        name: &pack.name,
        description: &pack.description,
        game_version: &pack.game_version,
        target_profile_id: &pack.target_profile_id,
        created_at: &pack.created_at,
        updated_at: &pack.updated_at,
        items,
    };
    serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())
}

pub fn sanitize_single_line(val: &str) -> String {
    val.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub const MAX_CONVOY_SERVER_MODS: usize = 100;

pub fn export_convoy_server_packages(
    pack: &Modpack,
    mods_by_id: &HashMap<String, ModInfo>,
) -> (String, String) {
    let enabled: Vec<_> = pack.items.iter().filter(|i| i.enabled).collect();
    let mut optional_count = 0usize;
    let mut missing_sha_count = 0usize;
    for item in &enabled {
        let info = mods_by_id.get(&item.package_id);
        let is_opt = info.and_then(|m| m.mp_optional) == Some(true);
        if is_opt {
            optional_count += 1;
        }
        let has_sha = info
            .and_then(|m| m.content_fingerprint.as_deref())
            .map(is_valid_sha256_fingerprint)
            .unwrap_or(false);
        if !has_sha && !is_opt {
            missing_sha_count += 1;
        }
    }

    let mut summary_parts = vec![format!("{} active mod(s)", enabled.len())];
    if enabled.len() > MAX_CONVOY_SERVER_MODS {
        summary_parts.push(format!(
            "WARNING: exceeds {MAX_CONVOY_SERVER_MODS}-mod Convoy limit ({}/{MAX_CONVOY_SERVER_MODS}) — export blocked",
            enabled.len()
        ));
        if optional_count > 0 {
            summary_parts.push(format!("{optional_count} optional"));
        }
        if missing_sha_count > 0 {
            summary_parts.push(format!("{missing_sha_count} missing SHA-256"));
        }
        return (String::new(), summary_parts.join(" · "));
    }

    let safe_pack_name = sanitize_single_line(&pack.name);
    let mut lines = vec![
        "SiiNunit".to_string(),
        "{".to_string(),
        format!(
            "// ALL TS Mod Manager Server Mod List Preview for {} ({}) — {} active mod(s)",
            safe_pack_name,
            pack.game.short_name(),
            enabled.len()
        ),
        "// Planning reference only: NOT a complete server_packages.sii (missing map/DLC data and server_packages.dat).".to_string(),
        "// Run 'export_server_packages' in the in-game console to generate both required server files.".to_string(),
        "server_packages_info : _nameless.haulpack_preview {".to_string(),
        format!(" time_stamp: {}", chrono::Utc::now().timestamp()),
        format!(" mod_list: {}", enabled.len()),
    ];
    for (idx, item) in enabled.iter().rev().enumerate() {
        let esc_pkg =
            crate::ets2::sii_parser::escape_sii_string(&sanitize_single_line(&item.package_id));
        let esc_name =
            crate::ets2::sii_parser::escape_sii_string(&sanitize_single_line(&item.display_name));
        lines.push(format!(" mod_list[{idx}]: \"{esc_pkg}|{esc_name}\""));
    }
    lines.push("}".to_string());
    lines.push("}".to_string());

    summary_parts.push(format!(
        "{}/{MAX_CONVOY_SERVER_MODS} Convoy limit",
        enabled.len()
    ));
    if optional_count > 0 {
        summary_parts.push(format!("{optional_count} optional"));
    }
    if missing_sha_count > 0 {
        summary_parts.push(format!("{missing_sha_count} missing SHA-256"));
    }
    (lines.join("\n"), summary_parts.join(" · "))
}

pub fn export_readable_text(
    pack: &Modpack,
    mods_by_id: &HashMap<String, ModInfo>,
    include_links: bool,
) -> String {
    let mut lines = vec![
        format!("=== {} ({} mods) ===", pack.name, pack.items.len()),
        format!(
            "Priority: #01 (TOP / Highest Priority) -> #{:02} (BOTTOM / Lowest Priority)",
            pack.items.len()
        ),
        String::new(),
    ];

    for (idx, item) in pack.items.iter().enumerate() {
        let rank = format!("{:02}", idx + 1);
        let state = if item.enabled { "[ON]" } else { "[OFF]" };
        let ws_id = item
            .workshop_id
            .clone()
            .or_else(|| {
                mods_by_id
                    .get(&item.package_id)
                    .and_then(|m| m.workshop_id.clone())
            })
            .or_else(|| package_id_to_workshop_id(&item.package_id));
        let link = match (include_links, ws_id) {
            (true, Some(id)) => {
                format!(" (https://steamcommunity.com/sharedfiles/filedetails/?id={id})")
            }
            _ => String::new(),
        };
        lines.push(format!("#{rank} {state} {}{link}", item.display_name));
    }

    lines.join("\n")
}

fn norm_ver(s: &str) -> String {
    s.trim().trim_start_matches(['v', 'V']).to_lowercase()
}

fn major_minor(v: &str) -> Option<String> {
    let parts: Vec<&str> = v.trim().split('.').collect();
    if parts.len() >= 2 && !parts[0].is_empty() && !parts[1].is_empty() {
        let minor: String = parts[1]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if !minor.is_empty() {
            return Some(format!("{}.{}", parts[0], minor));
        }
    }
    None
}

/// Pre-indexed O(1) lookup table over a slice of installed mods, eliminating O(N*M)
/// scans when matching large share payloads against large mod libraries.
struct ModLookupIndex<'a> {
    by_norm_pkg: HashMap<String, &'a ModInfo>,
    by_ws_id: HashMap<&'a str, &'a ModInfo>,
    by_lower_name: HashMap<String, &'a ModInfo>,
}

impl<'a> ModLookupIndex<'a> {
    fn from_slice(all_mods: &'a [ModInfo]) -> Self {
        let mut by_norm_pkg = HashMap::with_capacity(all_mods.len());
        let mut by_ws_id = HashMap::new();
        let mut by_lower_name = HashMap::with_capacity(all_mods.len());
        for m in all_mods {
            if let Some(norm) = normalize_package_identifier(&m.package_id) {
                by_norm_pkg.entry(norm).or_insert(m);
            }
            if let Some(ws) = m.workshop_id.as_deref() {
                by_ws_id.entry(ws).or_insert(m);
            }
            let lower_name = m.display_name.trim().to_lowercase();
            if !lower_name.is_empty() {
                by_lower_name.entry(lower_name).or_insert(m);
            }
        }
        Self {
            by_norm_pkg,
            by_ws_id,
            by_lower_name,
        }
    }

    fn match_mod(
        &self,
        package_id: Option<&str>,
        workshop_id: Option<&str>,
        display_name: Option<&str>,
        allow_name_fallback: bool,
    ) -> Option<&'a ModInfo> {
        if let Some(pkg) = package_id.and_then(normalize_package_identifier) {
            if let Some(&m) = self.by_norm_pkg.get(&pkg) {
                return Some(m);
            }
        }
        if let Some(ws) = workshop_id.and_then(parse_workshop_numeric_id) {
            if let Some(&m) = self.by_ws_id.get(ws.as_str()) {
                return Some(m);
            }
        }
        if allow_name_fallback {
            if let Some(name) = display_name {
                let norm = name.trim().to_lowercase();
                if !norm.is_empty() {
                    if let Some(&m) = self.by_lower_name.get(&norm) {
                        return Some(m);
                    }
                }
            }
        }
        None
    }
}

/// Builds a normalized-package-key -> canonical `ModInfo.package_id` lookup map once per
/// library snapshot so UI panels (e.g. Compare & Merge) resolve aliases in O(1) per item.
pub(crate) fn build_normalized_mod_index(
    mods_by_id: &HashMap<String, ModInfo>,
) -> HashMap<String, String> {
    let mut index = HashMap::with_capacity(mods_by_id.len());
    for (pkg_id, m) in mods_by_id {
        if let Some(norm) = normalize_package_identifier(&m.package_id) {
            index.entry(norm).or_insert_with(|| pkg_id.clone());
        }
    }
    index
}

pub(crate) fn evaluate_item_verification(
    matched: Option<&ModInfo>,
    expected_version: Option<&str>,
    expected_fingerprint: Option<&str>,
    enabled: bool,
    mp_optional: Option<bool>,
) -> (bool, bool, bool) {
    if !enabled {
        return (false, false, false);
    }
    let Some(m) = matched else {
        return (false, false, false);
    };

    let exp_v = expected_version.map(norm_ver).filter(|s| !s.is_empty());
    let act_v = {
        let v = norm_ver(&m.version);
        if v.is_empty() {
            None
        } else {
            Some(v)
        }
    };
    let version_mismatch = match (&exp_v, &act_v) {
        (Some(e), Some(a)) => e != a,
        _ => false,
    };

    let exp_f = expected_fingerprint
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let act_f = m
        .content_fingerprint
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let fingerprint_mismatch = match (&exp_f, &act_f) {
        (Some(e), Some(a)) => {
            // Only compare fingerprints of the same valid algorithm family (both valid sha256: or both q1:)
            let same_scheme = (is_valid_sha256_fingerprint(e) && is_valid_sha256_fingerprint(a))
                || (e.starts_with("q1:") && a.starts_with("q1:"))
                || (!e.contains(':') && !a.contains(':'));
            same_scheme && e != a
        }
        _ => false,
    };

    let full_fp_verified = match (&exp_f, &act_f) {
        (Some(e), Some(a)) => {
            is_valid_sha256_fingerprint(e) && is_valid_sha256_fingerprint(a) && e == a
        }
        _ => false,
    };

    // Exact full SHA-256 content match qualifies as verified even if manifest version is blank.
    // Without a matching full SHA-256 hash, required mods stay unverified (PartiallyVerified).
    let unverified = !full_fp_verified && mp_optional != Some(true);

    (version_mismatch, fingerprint_mismatch, unverified)
}

struct ConflictEntry<'a> {
    enabled: bool,
    package_id: Option<&'a str>,
    workshop_id: Option<&'a str>,
    matched_mod: Option<&'a ModInfo>,
    display_name: &'a str,
    explicit_conflict: Option<&'a str>,
}

fn uf_find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

/// Shared O(N) Union-Find detector for duplicate enabled packages (across all canonical aliases
/// and explicit IDs) and contradictory package/workshop identity metadata.
fn find_enabled_conflicts(
    entries: &[ConflictEntry<'_>],
) -> (
    Vec<DuplicateRowConflict>,
    Vec<Option<usize>>,
    Vec<IdentityConflict>,
) {
    let n = entries.len();
    let mut parent: Vec<usize> = (0..n).collect();
    let mut first_row_for_key: HashMap<String, usize> = HashMap::new();
    let mut identity_conflicts = Vec::new();
    let mut enabled_indices = Vec::new();

    for (idx, e) in entries.iter().enumerate() {
        if !e.enabled {
            continue;
        }
        enabled_indices.push(idx);
        if let Some(reason) = e.explicit_conflict {
            identity_conflicts.push(IdentityConflict {
                row: idx + 1,
                package_id: e.package_id.unwrap_or_default().to_string(),
                workshop_id: e.workshop_id.unwrap_or_default().to_string(),
                reason: reason.to_string(),
            });
        } else if let Some(ic) =
            check_identity_conflict(idx + 1, e.package_id, e.workshop_id, e.matched_mod)
        {
            identity_conflicts.push(ic);
        }
        let keys = canonical_package_keys(
            e.package_id,
            e.workshop_id,
            e.matched_mod.map(|m| m.package_id.as_str()),
        );
        for key in keys {
            if let Some(&first_idx) = first_row_for_key.get(&key) {
                let r1 = uf_find(&mut parent, first_idx);
                let r2 = uf_find(&mut parent, idx);
                if r1 != r2 {
                    if r1 < r2 {
                        parent[r2] = r1;
                    } else {
                        parent[r1] = r2;
                    }
                }
            } else {
                first_row_for_key.insert(key, idx);
            }
        }
    }

    let mut root_order: Vec<usize> = Vec::new();
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for idx in enabled_indices {
        let root = uf_find(&mut parent, idx);
        groups
            .entry(root)
            .or_insert_with(|| {
                root_order.push(root);
                Vec::new()
            })
            .push(idx);
    }

    let mut duplicate_conflicts = Vec::new();
    let mut item_group = vec![None; n];
    for root in root_order {
        if let Some(member_indices) = groups.remove(&root) {
            if member_indices.len() >= 2 {
                let group_idx = duplicate_conflicts.len();
                for &m_idx in &member_indices {
                    item_group[m_idx] = Some(group_idx);
                }
                let rep = &entries[member_indices[0]];
                let rep_pkg = rep
                    .matched_mod
                    .map(|m| m.package_id.clone())
                    .or_else(|| {
                        canonical_materialized_package_id(rep.package_id, rep.workshop_id, None)
                    })
                    .or_else(|| rep.package_id.map(str::to_string))
                    .unwrap_or_default();
                let rows: Vec<usize> = member_indices.into_iter().map(|i| i + 1).collect();
                duplicate_conflicts.push(DuplicateRowConflict {
                    package_id: rep_pkg,
                    display_name: rep.display_name.to_string(),
                    rows,
                });
            }
        }
    }

    (duplicate_conflicts, item_group, identity_conflicts)
}

pub(crate) fn find_enabled_pack_item_conflicts_indexed(
    items: &[ModpackItem],
    mods_by_id: &HashMap<String, ModInfo>,
    mods_by_norm_key: &HashMap<String, String>,
) -> (Vec<DuplicateRowConflict>, Vec<IdentityConflict>) {
    let entries: Vec<ConflictEntry<'_>> = items
        .iter()
        .map(|item| {
            let matched = mods_by_id.get(&item.package_id).or_else(|| {
                let norm = normalize_package_identifier(&item.package_id)?;
                let actual_id = mods_by_norm_key.get(&norm)?;
                mods_by_id.get(actual_id)
            });
            ConflictEntry {
                enabled: item.enabled,
                package_id: Some(item.package_id.as_str()),
                workshop_id: item.workshop_id.as_deref(),
                matched_mod: matched,
                display_name: item.display_name.as_str(),
                explicit_conflict: None,
            }
        })
        .collect();
    let (dups, _, id_conflicts) = find_enabled_conflicts(&entries);
    (dups, id_conflicts)
}

pub(crate) fn find_enabled_pack_item_conflicts(
    items: &[ModpackItem],
    mods_by_id: &HashMap<String, ModInfo>,
) -> (Vec<DuplicateRowConflict>, Vec<IdentityConflict>) {
    let mut lazy_norm_index: Option<HashMap<String, &ModInfo>> = None;
    let entries: Vec<ConflictEntry<'_>> = items
        .iter()
        .map(|item| {
            let matched = mods_by_id.get(&item.package_id).or_else(|| {
                if mods_by_id.is_empty() {
                    return None;
                }
                let norm = normalize_package_identifier(&item.package_id)?;
                let idx = lazy_norm_index.get_or_insert_with(|| {
                    let mut map = HashMap::with_capacity(mods_by_id.len());
                    for m in mods_by_id.values() {
                        if let Some(k) = normalize_package_identifier(&m.package_id) {
                            map.entry(k).or_insert(m);
                        }
                    }
                    map
                });
                idx.get(&norm).copied()
            });
            ConflictEntry {
                enabled: item.enabled,
                package_id: Some(item.package_id.as_str()),
                workshop_id: item.workshop_id.as_deref(),
                matched_mod: matched,
                display_name: item.display_name.as_str(),
                explicit_conflict: None,
            }
        })
        .collect();
    let (dups, _, id_conflicts) = find_enabled_conflicts(&entries);
    (dups, id_conflicts)
}

pub(crate) fn format_enabled_pack_conflicts_error(
    action_prefix: &str,
    duplicates: &[DuplicateRowConflict],
    identity_conflicts: &[IdentityConflict],
) -> Option<String> {
    if duplicates.is_empty() && identity_conflicts.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    if !duplicates.is_empty() {
        let summary: Vec<String> = duplicates
            .iter()
            .take(8)
            .map(|d| {
                format!(
                    "{} ({}) on rows {}",
                    d.display_name,
                    d.package_id,
                    format_conflict_rows_summary(&d.rows, 8)
                )
            })
            .collect();
        let extra = if duplicates.len() > 8 {
            format!(" (+{} more group(s))", duplicates.len() - 8)
        } else {
            String::new()
        };
        parts.push(format!(
            "duplicate enabled mod(s): {}{extra}",
            summary.join("; ")
        ));
    }
    if !identity_conflicts.is_empty() {
        let summary: Vec<String> = identity_conflicts
            .iter()
            .take(6)
            .map(|ic| format!("row #{}: {}", ic.row, ic.reason))
            .collect();
        let extra = if identity_conflicts.len() > 6 {
            format!(" (+{} more)", identity_conflicts.len() - 6)
        } else {
            String::new()
        };
        parts.push(format!(
            "contradictory package/workshop metadata: {}{extra}",
            summary.join("; ")
        ));
    }
    Some(format!(
        "{action_prefix}: {}. Remove, fix, or disable conflicting rows first.",
        parts.join("; ")
    ))
}

pub(crate) fn recompute_preview_readiness(
    preview: &mut ShareImportPreview,
    current_game: GameId,
    current_game_version: Option<&str>,
) {
    let mut missing_required = 0usize;
    let mut mismatch_count = 0usize;
    let mut unverified_count = 0usize;

    let entries: Vec<ConflictEntry<'_>> = preview
        .items
        .iter()
        .map(|it| ConflictEntry {
            enabled: it.enabled,
            package_id: it.package_id.as_deref(),
            workshop_id: it.workshop_id.as_deref(),
            matched_mod: it.matched_mod.as_ref(),
            display_name: it.display_name.as_str(),
            explicit_conflict: it.identity_conflict_reason.as_deref(),
        })
        .collect();
    let (duplicate_conflicts, item_groups, identity_conflicts) = find_enabled_conflicts(&entries);
    for (it, grp) in preview.items.iter_mut().zip(item_groups) {
        it.duplicate_conflict_group = grp;
    }

    let mut enabled_count = 0usize;
    for it in &preview.items {
        if !it.enabled {
            continue;
        }
        enabled_count += 1;
        if it.mp_optional == Some(true) {
            continue;
        }
        if it.status == "missing" {
            missing_required += 1;
        } else {
            if it.version_mismatch || it.fingerprint_mismatch {
                mismatch_count += 1;
            }
            if it.unverified {
                unverified_count += 1;
            }
        }
    }

    let (game_mismatch, game_unknown) = match preview.game {
        Some(g) => (g != current_game, false),
        None => (false, true),
    };

    let (game_version_mismatch, game_version_unknown) = match (
        preview.game_version.as_deref().and_then(major_minor),
        current_game_version.and_then(major_minor),
    ) {
        (Some(exp), Some(cur)) => (exp != cur, false),
        _ => (false, true),
    };

    preview.is_empty_pack = preview.items.is_empty();
    preview.has_no_enabled_mods = !preview.is_empty_pack && enabled_count == 0;
    preview.duplicate_conflicts = duplicate_conflicts;
    preview.identity_conflicts = identity_conflicts;
    preview.unverified_count = unverified_count;
    preview.game_version_mismatch = game_version_mismatch;
    preview.game_mismatch = game_mismatch;
    preview.convoy_readiness = if preview.is_empty_pack
        || preview.has_no_enabled_mods
        || !preview.duplicate_conflicts.is_empty()
        || !preview.identity_conflicts.is_empty()
        || missing_required > 0
        || mismatch_count > 0
        || game_version_mismatch
        || game_mismatch
    {
        ConvoyReadiness::NotReady
    } else if unverified_count > 0 || game_version_unknown || game_unknown {
        ConvoyReadiness::PartiallyVerified
    } else {
        ConvoyReadiness::Ready
    };
}

fn finalize_preview(
    detected_format: String,
    game: Option<GameId>,
    pack_name: Option<String>,
    game_version: Option<String>,
    items: Vec<ShareParsedItem>,
    current_game: GameId,
    current_game_version: Option<&str>,
) -> ShareImportPreview {
    let mut preview = ShareImportPreview {
        detected_format,
        game,
        pack_name,
        game_version,
        items,
        convoy_readiness: ConvoyReadiness::PartiallyVerified,
        unverified_count: 0,
        game_version_mismatch: false,
        game_mismatch: false,
        duplicate_conflicts: Vec::new(),
        identity_conflicts: Vec::new(),
        is_empty_pack: false,
        has_no_enabled_mods: false,
    };
    recompute_preview_readiness(&mut preview, current_game, current_game_version);
    preview
}

fn looks_like_profile_sii(trimmed: &str) -> bool {
    if trimmed.contains("active_mods[") {
        return true;
    }
    let has_sii_header = trimmed.starts_with("SiiNunit")
        || trimmed
            .lines()
            .any(|l| l.trim_start().starts_with("user_profile"));
    let has_active_mods_field = trimmed.lines().any(|l| {
        let t = l.trim_start();
        t.starts_with("active_mods:") || t.starts_with("active_mods ")
    });
    has_sii_header && (has_active_mods_field || trimmed.contains("user_profile :"))
}

fn is_boundary_byte(b: u8) -> bool {
    !b.is_ascii_alphanumeric() && b != b'_'
}

fn has_left_boundary(bytes: &[u8], token_start: usize) -> bool {
    token_start == 0 || is_boundary_byte(bytes[token_start - 1])
}

fn has_right_boundary(bytes: &[u8], token_end: usize) -> bool {
    token_end >= bytes.len() || is_boundary_byte(bytes[token_end])
}

/// Scans a plain-text line for EVERY recognized Steam Workshop identifier (Workshop URLs,
/// `mod_workshop_package.<16-hex>`, and `steam_workshop_id:<digits>`), enforcing separate
/// left/right token boundaries, validating ASCII byte slices before UTF-8 conversion
/// (preventing multibyte panics), and deduplicating in O(1) via `HashSet`.
fn extract_workshop_tokens_from_text_line(
    line: &str,
) -> (Option<String>, Option<String>, Option<String>) {
    let lower = line.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut sample_ids: Vec<String> = Vec::new();
    let mut total_distinct: usize = 0;
    let mut push_id = |id: String| {
        if seen_ids.insert(id.clone()) {
            total_distinct += 1;
            if sample_ids.len() < 8 {
                sample_ids.push(id);
            }
        }
    };

    // 1. All Workshop URLs: steamcommunity.com/sharedfiles/filedetails/?id=<digits>
    let url_needle = "steamcommunity.com/sharedfiles/filedetails/?id=";
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find(url_needle) {
        let tok_start = pos + rel;
        let start = tok_start + url_needle.len();
        if has_left_boundary(bytes, tok_start) {
            let digits_len = bytes[start..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count();
            let end = start + digits_len;
            if digits_len > 0 && has_right_boundary(bytes, end) {
                if let Ok(digit_str) = std::str::from_utf8(&bytes[start..end]) {
                    if let Some(ws) = parse_workshop_numeric_id(digit_str) {
                        push_id(ws);
                    }
                }
            }
        }
        pos = start;
    }

    // 2. All explicit mod_workshop_package.<16-hex> identifiers with ASCII byte validation
    let hex_needle = "mod_workshop_package.";
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find(hex_needle) {
        let tok_start = pos + rel;
        let hex_start = tok_start + hex_needle.len();
        if has_left_boundary(bytes, tok_start) && hex_start + 16 <= bytes.len() {
            let hex_end = hex_start + 16;
            let hex_bytes = &bytes[hex_start..hex_end];
            if hex_bytes.iter().all(|b| b.is_ascii_hexdigit()) && has_right_boundary(bytes, hex_end)
            {
                if let Ok(hex_str) = std::str::from_utf8(hex_bytes) {
                    if let Ok(num) = u64::from_str_radix(hex_str, 16) {
                        push_id(num.to_string());
                    }
                }
            }
        }
        pos = hex_start;
    }

    // 3. All explicit steam_workshop_id:<digits> identifiers with left/right boundaries
    let steam_needle = "steam_workshop_id:";
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find(steam_needle) {
        let tok_start = pos + rel;
        let val_start = tok_start + steam_needle.len();
        if has_left_boundary(bytes, tok_start) {
            let ws_skip = bytes[val_start..]
                .iter()
                .take_while(|b| b.is_ascii_whitespace())
                .count();
            let d_start = val_start + ws_skip;
            let digits_len = bytes[d_start..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count();
            let d_end = d_start + digits_len;
            if digits_len > 0 && has_right_boundary(bytes, d_end) {
                if let Ok(digit_str) = std::str::from_utf8(&bytes[d_start..d_end]) {
                    if let Some(ws) = parse_workshop_numeric_id(digit_str) {
                        push_id(ws);
                    }
                }
            }
        }
        pos = val_start;
    }

    match total_distinct {
        0 => (None, None, None),
        1 => {
            let ws = sample_ids.remove(0);
            let pkg = workshop_id_to_package_id(&ws);
            (pkg, Some(ws), None)
        }
        _ => {
            let first_pkg = workshop_id_to_package_id(&sample_ids[0]);
            let second_ws = sample_ids[1].clone();
            let suffix = if total_distinct > sample_ids.len() {
                format!(" (+{} more)", total_distinct - sample_ids.len())
            } else {
                String::new()
            };
            let reason = format!(
                "Line contains multiple conflicting Steam Workshop IDs: {}{suffix}",
                sample_ids.join(", ")
            );
            (first_pkg, Some(second_ws), Some(reason))
        }
    }
}

fn strip_list_rank_prefix(line: &str) -> String {
    let t = line.trim_start();
    // Bullet prefixes: "* ", "• ", "- "
    if let Some(rest) = t.strip_prefix(['*', '•']) {
        if rest.starts_with(char::is_whitespace) {
            return rest.trim_start().to_string();
        }
    }
    if let Some(rest) = t.strip_prefix("- ") {
        return rest.trim_start().to_string();
    }
    // Hash-rank prefixes: "#01 ", "#1. ", "#1) "
    if let Some(after_hash) = t.strip_prefix('#') {
        let digits_len = after_hash
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digits_len > 0 {
            let after_digits = &after_hash[digits_len..];
            if after_digits.starts_with(char::is_whitespace) {
                return after_digits.trim_start().to_string();
            }
            if let Some(rest) = after_digits
                .strip_prefix(['.', ')', ':'])
                .or_else(|| after_digits.strip_prefix(" -"))
            {
                if rest.starts_with(char::is_whitespace) {
                    return rest.trim_start().to_string();
                }
            }
        }
    }
    // Numbered list prefixes: "1. ", "1) ", "1: ", "1 - " (NOT "2024 Mod" or "18-Speed")
    let digits_len = t.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len > 0 && digits_len <= 4 {
        let after_digits = &t[digits_len..];
        if let Some(rest) = after_digits.strip_prefix(['.', ')', ':']) {
            if rest.starts_with(char::is_whitespace) {
                return rest.trim_start().to_string();
            }
        }
        if let Some(rest) = after_digits.strip_prefix(" - ") {
            return rest.trim_start().to_string();
        }
    }
    t.to_string()
}

pub fn parse_shared_load_order(
    raw_input: &str,
    all_mods: &[ModInfo],
    current_game: GameId,
    current_game_version: Option<&str>,
) -> Result<ShareImportPreview, String> {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() {
        return Ok(finalize_preview(
            "text".into(),
            None,
            None,
            None,
            Vec::new(),
            current_game,
            current_game_version,
        ));
    }

    let mod_index = ModLookupIndex::from_slice(all_mods);

    if let Some(encoded) = trimmed.strip_prefix("HAULPACK1:") {
        let compact: String = encoded
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect();
        let bytes = URL_SAFE_NO_PAD
            .decode(compact)
            .map_err(|e| format!("Invalid HAULPACK1 share code: {e}"))?;
        let mut decoder = DeflateDecoder::new(&bytes[..]).take(MAX_SHARE_DECODE_BYTES + 1);
        let mut decoded_bytes = Vec::new();
        decoder
            .read_to_end(&mut decoded_bytes)
            .map_err(|e| format!("Corrupt HAULPACK1 share code: {e}"))?;
        if decoded_bytes.len() as u64 > MAX_SHARE_DECODE_BYTES {
            return Err("Share code exceeds maximum allowed size (2 MiB).".into());
        }
        let json_str = String::from_utf8(decoded_bytes)
            .map_err(|e| format!("Invalid UTF-8 in HAULPACK1 share code: {e}"))?;
        let payload: CompactSharePayload =
            serde_json::from_str(&json_str).map_err(|e| format!("Invalid share payload: {e}"))?;
        if payload.v != 1 {
            return Err(format!(
                "Unsupported HAULPACK share code version: v{} (expected v1).",
                payload.v
            ));
        }
        if payload.m.len() > MAX_SHARE_ITEMS {
            return Err(format!(
                "Share payload contains too many items ({}; maximum supported is {MAX_SHARE_ITEMS}).",
                payload.m.len()
            ));
        }

        let items = payload
            .m
            .into_iter()
            .map(|entry| {
                let raw_pkg = Some(entry.p.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let explicit_ws = entry
                    .w
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let ws_id = explicit_ws
                    .clone()
                    .or_else(|| raw_pkg.as_deref().and_then(package_id_to_workshop_id));
                let contradicts =
                    check_identity_conflict(1, raw_pkg.as_deref(), explicit_ws.as_deref(), None)
                        .is_some();
                let matched = mod_index.match_mod(
                    raw_pkg.as_deref(),
                    if contradicts { None } else { ws_id.as_deref() },
                    Some(&entry.d),
                    false,
                );
                let enabled = entry.e == 1;
                let effective_optional = match matched {
                    Some(m) => m.mp_optional,
                    None => entry.o,
                };
                let (version_mismatch, fingerprint_mismatch, unverified) =
                    evaluate_item_verification(
                        matched,
                        entry.v.as_deref(),
                        entry.f.as_deref(),
                        enabled,
                        effective_optional,
                    );
                let resolved_pkg = if contradicts {
                    raw_pkg
                } else {
                    canonical_materialized_package_id(
                        raw_pkg.as_deref(),
                        ws_id.as_deref(),
                        matched.map(|m| m.package_id.as_str()),
                    )
                };
                ShareParsedItem {
                    raw: format!("{}|{}", entry.p, entry.d),
                    package_id: resolved_pkg,
                    display_name: matched.map(|m| m.display_name.clone()).unwrap_or(entry.d),
                    workshop_url: ws_id
                        .as_deref()
                        .and_then(parse_workshop_numeric_id)
                        .map(|id| {
                            format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}")
                        }),
                    workshop_id: ws_id,
                    enabled,
                    status: if matched.is_some() {
                        "matched".into()
                    } else {
                        "missing".into()
                    },
                    matched_mod: matched.map(clone_mod_for_preview),
                    expected_version: entry.v,
                    version_mismatch,
                    expected_fingerprint: entry.f,
                    fingerprint_mismatch,
                    unverified,
                    mp_optional: effective_optional,
                    duplicate_conflict_group: None,
                    identity_conflict_reason: None,
                }
            })
            .collect();

        return Ok(finalize_preview(
            "haulpack1".into(),
            payload.gid,
            Some(sanitize_single_line(&payload.n)),
            payload.g,
            items,
            current_game,
            current_game_version,
        ));
    }

    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            let arr = if let Some(a) = val.as_array() {
                Some(a)
            } else {
                val.get("items").and_then(|v| v.as_array())
            };
            if let Some(raw_items) = arr {
                if raw_items.len() > MAX_SHARE_ITEMS {
                    return Err(format!(
                        "Share payload contains too many items ({}; maximum supported is {MAX_SHARE_ITEMS}).",
                        raw_items.len()
                    ));
                }
                let items = raw_items
                    .iter()
                    .map(|entry| {
                        let pkg = entry
                            .get("packageId")
                            .or_else(|| entry.get("p"))
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let name = entry
                            .get("displayName")
                            .or_else(|| entry.get("name"))
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
                            .or_else(|| pkg.clone())
                            .unwrap_or_else(|| "Unknown Mod".into());
                        let explicit_ws = parse_json_workshop_id_field(entry);
                        let ws_id = explicit_ws
                            .clone()
                            .or_else(|| pkg.as_deref().and_then(package_id_to_workshop_id));
                        let enabled = entry
                            .get("enabled")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(true);
                        let expected_version = entry
                            .get("version")
                            .and_then(|v| v.as_str())
                            .map(str::to_string);
                        let expected_fingerprint = entry
                            .get("contentFingerprint")
                            .and_then(|v| v.as_str())
                            .map(str::to_string);
                        let mp_optional = entry.get("mpOptional").and_then(|v| v.as_bool());
                        let contradicts = check_identity_conflict(
                            1,
                            pkg.as_deref(),
                            explicit_ws.as_deref(),
                            None,
                        )
                        .is_some();
                        let allow_name_fallback = pkg.is_none() && ws_id.is_none();
                        let matched = mod_index.match_mod(
                            pkg.as_deref(),
                            if contradicts { None } else { ws_id.as_deref() },
                            Some(&name),
                            allow_name_fallback,
                        );
                        let effective_optional = match matched {
                            Some(m) => m.mp_optional,
                            None => mp_optional,
                        };
                        let (version_mismatch, fingerprint_mismatch, unverified) =
                            evaluate_item_verification(
                                matched,
                                expected_version.as_deref(),
                                expected_fingerprint.as_deref(),
                                enabled,
                                effective_optional,
                            );
                        let resolved_pkg = if contradicts {
                            pkg
                        } else {
                            canonical_materialized_package_id(
                                pkg.as_deref(),
                                ws_id.as_deref(),
                                matched.map(|m| m.package_id.as_str()),
                            )
                        };
                        ShareParsedItem {
                            raw: entry.to_string(),
                            package_id: resolved_pkg,
                            display_name: matched.map(|m| m.display_name.clone()).unwrap_or(name),
                            workshop_url: ws_id
                                .as_deref()
                                .and_then(parse_workshop_numeric_id)
                                .map(|id| {
                                    format!(
                                        "https://steamcommunity.com/sharedfiles/filedetails/?id={id}"
                                    )
                                }),
                            workshop_id: ws_id,
                            enabled,
                            status: if matched.is_some() {
                                "matched".into()
                            } else {
                                "missing".into()
                            },
                            matched_mod: matched.map(clone_mod_for_preview),
                            expected_version,
                            version_mismatch,
                            expected_fingerprint,
                            fingerprint_mismatch,
                            unverified,
                            mp_optional: effective_optional,
                            duplicate_conflict_group: None,
                            identity_conflict_reason: None,
                        }
                    })
                    .collect();

                let json_game = val
                    .get("game")
                    .and_then(|v| serde_json::from_value::<GameId>(v.clone()).ok());
                return Ok(finalize_preview(
                    "json".into(),
                    json_game,
                    val.get("name")
                        .and_then(|v| v.as_str())
                        .map(sanitize_single_line),
                    val.get("gameVersion")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    items,
                    current_game,
                    current_game_version,
                ));
            }
        }
    }

    if looks_like_profile_sii(trimmed) {
        let parsed = parse_profile_sii(trimmed);
        if parsed.active_mods.len() > MAX_SHARE_ITEMS {
            return Err(format!(
                "Profile SII contains too many active mods ({}; maximum supported is {MAX_SHARE_ITEMS}).",
                parsed.active_mods.len()
            ));
        }
        let items = parsed
            .active_mods
            .into_iter()
            .map(|entry| {
                let ws_id = package_id_to_workshop_id(&entry.package_id);
                let matched = mod_index.match_mod(
                    Some(&entry.package_id),
                    ws_id.as_deref(),
                    Some(&entry.display_name),
                    false,
                );
                let (version_mismatch, fingerprint_mismatch, unverified) =
                    evaluate_item_verification(matched, None, None, true, None);
                ShareParsedItem {
                    raw: format!("{}|{}", entry.package_id, entry.display_name),
                    package_id: canonical_materialized_package_id(
                        Some(&entry.package_id),
                        ws_id.as_deref(),
                        matched.map(|m| m.package_id.as_str()),
                    ),
                    display_name: matched
                        .map(|m| m.display_name.clone())
                        .unwrap_or(entry.display_name),
                    workshop_url: ws_id.as_ref().map(|id| {
                        format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}")
                    }),
                    workshop_id: ws_id,
                    enabled: true,
                    status: if matched.is_some() {
                        "matched".into()
                    } else {
                        "missing".into()
                    },
                    matched_mod: matched.map(clone_mod_for_preview),
                    expected_version: None,
                    version_mismatch,
                    expected_fingerprint: None,
                    fingerprint_mismatch,
                    unverified,
                    mp_optional: None,
                    duplicate_conflict_group: None,
                    identity_conflict_reason: None,
                }
            })
            .collect();

        return Ok(finalize_preview(
            "profile_sii".into(),
            None,
            if parsed.profile_name.is_empty() {
                Some("Imported Profile".into())
            } else {
                Some(sanitize_single_line(&parsed.profile_name))
            },
            None,
            items,
            current_game,
            current_game_version,
        ));
    }

    // Plain text / Discord / Reddit list
    let mut items = Vec::new();
    for raw_line in trimmed.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("===") || line.starts_with("Priority:") {
            continue;
        }
        let enabled = !line.to_uppercase().contains("[OFF]");

        let (package_id, ws_id, line_conflict) = extract_workshop_tokens_from_text_line(line);

        let mut cleaned = strip_list_rank_prefix(line);
        cleaned = cleaned
            .replace("[ON]", "")
            .replace("[OFF]", "")
            .replace("[on]", "")
            .replace("[off]", "");
        if let Some(idx) = cleaned.find("(http") {
            cleaned = cleaned[..idx].to_string();
        } else if let Some(idx) = cleaned.find("http") {
            cleaned = cleaned[..idx].to_string();
        }
        let cleaned = cleaned.trim().to_string();

        if cleaned.is_empty() && package_id.is_none() {
            continue;
        }
        if items.len() >= MAX_SHARE_ITEMS {
            return Err(format!(
                "Share text contains too many items (exceeds maximum supported {MAX_SHARE_ITEMS})."
            ));
        }

        let contradicts = line_conflict.is_some()
            || check_identity_conflict(
                items.len() + 1,
                package_id.as_deref(),
                ws_id.as_deref(),
                None,
            )
            .is_some();
        let matched = if contradicts {
            None
        } else {
            mod_index.match_mod(
                package_id.as_deref(),
                ws_id.as_deref(),
                Some(&cleaned),
                package_id.is_none() && ws_id.is_none(),
            )
        };
        let (version_mismatch, fingerprint_mismatch, unverified) =
            evaluate_item_verification(matched, None, None, enabled, None);

        items.push(ShareParsedItem {
            raw: line.to_string(),
            package_id: if contradicts {
                package_id.clone()
            } else {
                canonical_materialized_package_id(
                    package_id.as_deref(),
                    ws_id.as_deref(),
                    matched.map(|m| m.package_id.as_str()),
                )
            },
            display_name: matched.map(|m| m.display_name.clone()).unwrap_or_else(|| {
                if cleaned.is_empty() {
                    package_id.unwrap_or_else(|| "Unknown Mod".into())
                } else {
                    cleaned
                }
            }),
            workshop_url: if contradicts {
                None
            } else {
                ws_id.as_ref().map(|id| {
                    format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}")
                })
            },
            workshop_id: ws_id,
            enabled,
            status: if matched.is_some() {
                "matched".into()
            } else {
                "missing".into()
            },
            matched_mod: matched.map(clone_mod_for_preview),
            expected_version: None,
            version_mismatch,
            expected_fingerprint: None,
            fingerprint_mismatch,
            unverified,
            mp_optional: None,
            duplicate_conflict_group: None,
            identity_conflict_reason: line_conflict,
        });
    }

    Ok(finalize_preview(
        "text".into(),
        None,
        None,
        None,
        items,
        current_game,
        current_game_version,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ArchiveType, ModSource, ModpackItem};

    fn sample_mod(pkg: &str, name: &str, ver: &str, fp: Option<&str>) -> ModInfo {
        ModInfo {
            package_id: pkg.into(),
            display_name: name.into(),
            author: "SiSL".into(),
            version: ver.into(),
            categories: vec![],
            compatible_versions: vec![],
            description: String::new(),
            source: ModSource::Workshop,
            workshop_id: package_id_to_workshop_id(pkg),
            workshop_url: None,
            file_path: "/tmp".into(),
            has_icon: false,
            icon_rel_path: None,
            archive_type: ArchiveType::Directory,
            size_bytes: 10,
            modified_at: String::new(),
            local_mtime_secs: 0,
            mp_optional: None,
            workshop_updated_at: None,
            content_fingerprint: fp.map(str::to_string),
            dlc_dependencies: vec![],
        }
    }

    #[test]
    fn roundtrips_haulpack1_share_code_with_honest_3_state_convoy_verification() {
        let m1 = sample_mod(
            "mod_workshop_package.00000000267A5DC4",
            "SiSL's Mega Pack",
            "3.3",
            Some("sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"),
        );
        let mods = vec![m1.clone()];
        let pack = Modpack {
            id: "p1".into(),
            game: GameId::Ets2,
            name: "Convoy".into(),
            description: String::new(),
            game_version: Some("1.58.1.4s".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![
                ModpackItem {
                    package_id: m1.package_id.clone(),
                    display_name: m1.display_name.clone(),
                    enabled: true,
                    source: Some(ModSource::Workshop),
                    workshop_id: m1.workshop_id.clone(),
                    version: None,
                    note: None,
                },
                ModpackItem {
                    package_id: "disabled_missing_mod".into(),
                    display_name: "Disabled Mod".into(),
                    enabled: false,
                    source: Some(ModSource::Local),
                    workshop_id: None,
                    version: None,
                    note: None,
                },
            ],
        };

        let mut mods_map = HashMap::new();
        mods_map.insert(m1.package_id.clone(), m1.clone());
        let code = export_share_code(&pack, &mods_map).unwrap();
        assert!(code.starts_with("HAULPACK1:"));

        // 1. Exact full sha256 match + matching game & version => Convoy Ready
        let ready = parse_shared_load_order(&code, &mods, GameId::Ets2, Some("1.58.2.0")).unwrap();
        assert_eq!(ready.convoy_readiness, ConvoyReadiness::Ready);
        assert_eq!(ready.unverified_count, 0);
        assert!(!ready.game_version_mismatch);
        assert!(!ready.game_mismatch);

        // 1b. Cross-game (ETS2 pack pasted in ATS) => NotReady
        let wrong_gid =
            parse_shared_load_order(&code, &mods, GameId::Ats, Some("1.58.2.0")).unwrap();
        assert_eq!(wrong_gid.convoy_readiness, ConvoyReadiness::NotReady);
        assert!(wrong_gid.game_mismatch);

        // 1c. Sampled q1: fingerprint only => PartiallyVerified (never false Ready!)
        let mut sampled_mods = mods.clone();
        sampled_mods[0].content_fingerprint = Some("q1:abcdef0123456789".into());
        let sampled_prev =
            parse_shared_load_order(&code, &sampled_mods, GameId::Ets2, Some("1.58.1")).unwrap();
        assert_eq!(
            sampled_prev.convoy_readiness,
            ConvoyReadiness::PartiallyVerified
        );

        // 2. Game version mismatch => NotReady
        let wrong_game =
            parse_shared_load_order(&code, &mods, GameId::Ets2, Some("1.57.0")).unwrap();
        assert_eq!(wrong_game.convoy_readiness, ConvoyReadiness::NotReady);
        assert!(wrong_game.game_version_mismatch);

        // 3. Same version label, different full sha256 fingerprint => NotReady
        let mut diff_fp = mods.clone();
        diff_fp[0].content_fingerprint =
            Some("sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".into());
        let fp_bad =
            parse_shared_load_order(&code, &diff_fp, GameId::Ets2, Some("1.58.1")).unwrap();
        assert_eq!(fp_bad.convoy_readiness, ConvoyReadiness::NotReady);
        assert!(fp_bad.items[0].fingerprint_mismatch);

        // 4. Blank local version WITH matching full sha256 => Ready (hash is authoritative)
        let mut unknown_ver = mods.clone();
        unknown_ver[0].version = String::new();
        let verified_blank_ver =
            parse_shared_load_order(&code, &unknown_ver, GameId::Ets2, Some("1.58.1")).unwrap();
        assert_eq!(verified_blank_ver.convoy_readiness, ConvoyReadiness::Ready);
        assert_eq!(verified_blank_ver.unverified_count, 0);

        // 4b. Blank local version WITHOUT full sha256 => PartiallyVerified (never false Ready!)
        unknown_ver[0].content_fingerprint = Some("q1:abcdef0123456789".into());
        let partial =
            parse_shared_load_order(&code, &unknown_ver, GameId::Ets2, Some("1.58.1")).unwrap();
        assert_eq!(partial.convoy_readiness, ConvoyReadiness::PartiallyVerified);
        assert_eq!(partial.unverified_count, 1);

        // 5. Same display name, different package ID => must NOT false-match structured HAULPACK1
        let fake_same_name = vec![sample_mod(
            "different_pkg_id",
            "SiSL's Mega Pack",
            "3.3",
            Some("sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"),
        )];
        let no_match =
            parse_shared_load_order(&code, &fake_same_name, GameId::Ets2, Some("1.58.1")).unwrap();
        assert_eq!(no_match.items[0].status, "missing");
        assert_eq!(no_match.convoy_readiness, ConvoyReadiness::NotReady);
    }

    #[test]
    fn rejects_oversized_haulpack1_deflate_payload() {
        let huge = vec![b'A'; (MAX_SHARE_DECODE_BYTES as usize) + 1024];
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
        enc.write_all(&huge).unwrap();
        let comp = enc.finish().unwrap();
        let code = format!("HAULPACK1:{}", URL_SAFE_NO_PAD.encode(comp));
        assert!(parse_shared_load_order(&code, &[], GameId::Ets2, None).is_err());
    }

    #[test]
    fn verified_sha256_marks_blank_version_ready_and_strips_whitespace() {
        let fp = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let m1 = sample_mod(
            "mod_workshop_package.00000000267A5DC4",
            "NoVer Mod",
            "",
            Some(fp),
        );
        let pack = Modpack {
            id: "p1".into(),
            game: GameId::Ets2,
            name: "Convoy".into(),
            description: String::new(),
            game_version: Some("1.58".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![ModpackItem {
                package_id: m1.package_id.clone(),
                display_name: m1.display_name.clone(),
                enabled: true,
                source: Some(ModSource::Workshop),
                workshop_id: m1.workshop_id.clone(),
                version: None,
                note: None,
            }],
        };
        let mut map = HashMap::new();
        map.insert(m1.package_id.clone(), m1.clone());
        let code = export_share_code(&pack, &map).unwrap();
        // Inject internal newline/spaces like Discord/email wrapping
        let wrapped = format!(
            "HAULPACK1:\n  {}\n  {}",
            &code["HAULPACK1:".len()..code.len() - 4],
            &code[code.len() - 4..]
        );
        let prev = parse_shared_load_order(&wrapped, &[m1], GameId::Ets2, Some("1.58.1")).unwrap();
        assert_eq!(prev.convoy_readiness, ConvoyReadiness::Ready);
        assert_eq!(prev.unverified_count, 0);
        assert!(!prev.items[0].unverified);
    }

    #[test]
    fn plain_text_list_preserves_leading_digits_in_mod_names() {
        let input = "\
#01 [ON] 2024 Realistic Graphics\n\
2. 18-Speed Transmission\n\
3) Better Rain\n\
4: Night Sky\n\
5 - Horn Pack\n\
2025 Sound Mod\n";
        let prev = parse_shared_load_order(input, &[], GameId::Ets2, None).unwrap();
        let names: Vec<&str> = prev.items.iter().map(|i| i.display_name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "2024 Realistic Graphics",
                "18-Speed Transmission",
                "Better Rain",
                "Night Sky",
                "Horn Pack",
                "2025 Sound Mod",
            ]
        );
    }

    #[test]
    fn rejects_unsupported_share_payload_version_and_respects_local_mp_optional() {
        let bad_payload = r#"{"v":99,"n":"Future","m":[]}"#;
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(bad_payload.as_bytes()).unwrap();
        let code = format!(
            "HAULPACK1:{}",
            URL_SAFE_NO_PAD.encode(enc.finish().unwrap())
        );
        assert!(parse_shared_load_order(&code, &[], GameId::Ets2, None).is_err());

        // Sender claims optional=true, local mod says optional=false => must NOT treat as optional!
        let fp = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let mut local_mod = sample_mod(
            "mod_workshop_package.0000000000000001",
            "Req",
            "1.0",
            Some(fp),
        );
        local_mod.mp_optional = Some(false);
        let payload = r#"{"v":1,"gid":"ets2","n":"T","g":"1.58","m":[{"p":"mod_workshop_package.0000000000000001","d":"Req","e":1,"v":"1.0","o":true,"f":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}]}"#;
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(payload.as_bytes()).unwrap();
        let code = format!(
            "HAULPACK1:{}",
            URL_SAFE_NO_PAD.encode(enc.finish().unwrap())
        );
        let prev =
            parse_shared_load_order(&code, &[local_mod], GameId::Ets2, Some("1.58")).unwrap();
        assert_eq!(prev.items[0].mp_optional, Some(false));
        assert_eq!(prev.convoy_readiness, ConvoyReadiness::NotReady);
    }

    #[test]
    fn haulpack_json_roundtrip_reaches_convoy_ready_and_exports_server_packages() {
        let fp = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let m1 = sample_mod(
            "mod_workshop_package.00000000267A5DC4",
            "SiSL Mega Pack",
            "3.3",
            Some(fp),
        );
        let mut map = HashMap::new();
        map.insert(m1.package_id.clone(), m1.clone());
        let pack = Modpack {
            id: "p1".into(),
            game: GameId::Ets2,
            name: "Convoy JSON".into(),
            description: String::new(),
            game_version: Some("1.58.1.4s".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![ModpackItem {
                package_id: m1.package_id.clone(),
                display_name: m1.display_name.clone(),
                enabled: true,
                source: Some(ModSource::Workshop),
                workshop_id: m1.workshop_id.clone(),
                version: Some("3.3".into()),
                note: None,
            }],
        };
        let json = export_share_json(&pack, &map).unwrap();
        assert!(json.contains("contentFingerprint"));
        let prev = parse_shared_load_order(&json, &[m1], GameId::Ets2, Some("1.58.2.0")).unwrap();
        assert_eq!(prev.convoy_readiness, ConvoyReadiness::Ready);
        assert_eq!(prev.unverified_count, 0);

        let (sii, summary) = export_convoy_server_packages(&pack, &map);
        assert!(sii.contains("SiiNunit"));
        assert!(sii.contains("mod_list: 1"));
        assert!(
            sii.contains("mod_list[0]: \"mod_workshop_package.00000000267A5DC4|SiSL Mega Pack\"")
        );
        assert!(summary.contains("1/100 Convoy limit"));
    }

    #[test]
    fn convoy_server_packages_sanitizes_comment_and_control_injection() {
        let mut pack = Modpack {
            id: "evil".into(),
            game: GameId::Ets2,
            name: "Evil\npackage_name[]: \"injected\"\r\n\t#bad".into(),
            description: String::new(),
            game_version: Some("1.58".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![ModpackItem {
                package_id: "pkg\nInjected".into(),
                display_name: "Name\r\nactive_mods[]: \"boom\"".into(),
                enabled: true,
                source: Some(ModSource::Local),
                workshop_id: None,
                version: None,
                note: None,
            }],
        };
        let (sii, _) = export_convoy_server_packages(&pack, &HashMap::new());
        for line in sii.lines() {
            assert!(
                !line.trim_start().starts_with("package_name"),
                "Injected SII directive leaked: {line}"
            );
            assert!(
                !line.trim_start().starts_with("active_mods"),
                "Injected SII directive leaked: {line}"
            );
        }
        assert!(sii.lines().any(|l| l.starts_with(
            "// ALL TS Mod Manager Server Mod List Preview for Evil package_name[]:"
        )));
        assert!(sii.contains("mod_list[0]: \"pkg Injected|Name active_mods[]: \\\"boom\\\"\""));

        // Also ensure imported JSON pack names collapse newlines and control chars
        pack.name = "Imported\r\nEvil\x07Name".into();
        let json = export_share_json(&pack, &HashMap::new()).unwrap();
        let prev = parse_shared_load_order(&json, &[], GameId::Ets2, None).unwrap();
        assert_eq!(prev.pack_name.as_deref(), Some("Imported Evil Name"));
    }

    #[test]
    fn duplicate_enabled_aliases_and_empty_shares_never_reach_convoy_ready() {
        let fp = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let ws_pkg = workshop_id_to_package_id("2661499223").unwrap();
        let m_ws = sample_mod(&ws_pkg, "Belka", "1.0", Some(fp));

        // 1. Workshop alias conflict (row 1 numeric workshopId vs row 2 hex packageId vs row 3 steam_workshop_id:)
        let alias_json = format!(
            r#"{{
                "game": "ets2",
                "name": "Alias Dup",
                "gameVersion": "1.62.4.2",
                "items": [
                    {{"workshopId": "2661499223", "displayName": "Belka A", "enabled": true, "version": "1.0", "contentFingerprint": "{fp}"}},
                    {{"packageId": "{ws_pkg}", "displayName": "Belka B", "enabled": true, "version": "1.0", "contentFingerprint": "{fp}"}},
                    {{"packageId": "steam_workshop_id:2661499223", "displayName": "Belka C", "enabled": true, "version": "1.0", "contentFingerprint": "{fp}"}}
                ]
            }}"#
        );
        let prev_alias = parse_shared_load_order(
            &alias_json,
            std::slice::from_ref(&m_ws),
            GameId::Ets2,
            Some("1.62.4.2"),
        )
        .unwrap();
        assert_eq!(prev_alias.convoy_readiness, ConvoyReadiness::NotReady);
        assert_eq!(prev_alias.duplicate_conflicts.len(), 1);
        assert_eq!(prev_alias.duplicate_conflicts[0].rows, vec![1, 2, 3]);
        for it in &prev_alias.items {
            assert_eq!(it.duplicate_conflict_group, Some(0));
        }

        // 2. Enabled + disabled copy of the same package is NOT a duplicate-enabled conflict
        let disabled_dup_json = format!(
            r#"{{
                "game": "ets2",
                "name": "One Enabled One Disabled",
                "gameVersion": "1.62.4.2",
                "items": [
                    {{"packageId": "{ws_pkg}", "displayName": "Belka", "enabled": true, "version": "1.0", "contentFingerprint": "{fp}"}},
                    {{"packageId": "{ws_pkg}", "displayName": "Belka Old", "enabled": false, "version": "1.0", "contentFingerprint": "{fp}"}}
                ]
            }}"#
        );
        let prev_ok =
            parse_shared_load_order(&disabled_dup_json, &[m_ws], GameId::Ets2, Some("1.62.4.2"))
                .unwrap();
        assert!(prev_ok.duplicate_conflicts.is_empty());
        assert_eq!(prev_ok.convoy_readiness, ConvoyReadiness::Ready);

        // 3. Empty JSON share (0 items) MUST NOT receive Convoy Ready
        let empty_json = r#"{"game":"ets2","name":"Empty","gameVersion":"1.62.4.2","items":[]}"#;
        let prev_empty =
            parse_shared_load_order(empty_json, &[], GameId::Ets2, Some("1.62.4.2")).unwrap();
        assert!(prev_empty.is_empty_pack);
        assert!(!prev_empty.has_no_enabled_mods);
        assert_eq!(prev_empty.convoy_readiness, ConvoyReadiness::NotReady);
    }

    #[test]
    fn mixed_case_aliases_contradictory_metadata_disabled_only_empty_sii_and_large_dups() {
        // P2-1: Mixed-case Steam_Workshop_Id:42 vs mod_workshop_package.000000000000002A (both optional)
        let mixed_case = r#"{
            "game": "ets2",
            "gameVersion": "1.62.4.2",
            "items": [
                {"packageId": "mod_workshop_package.000000000000002A", "mpOptional": true},
                {"packageId": "Steam_Workshop_Id:42", "mpOptional": true}
            ]
        }"#;
        let prev_mc =
            parse_shared_load_order(mixed_case, &[], GameId::Ets2, Some("1.62.4.2")).unwrap();
        assert_eq!(prev_mc.convoy_readiness, ConvoyReadiness::NotReady);
        assert_eq!(prev_mc.duplicate_conflicts.len(), 1);
        assert_eq!(prev_mc.duplicate_conflicts[0].rows, vec![1, 2]);
        assert_eq!(
            prev_mc.items[1].package_id.as_deref(),
            Some("mod_workshop_package.000000000000002A")
        );

        // P2-2: Contradictory Workshop metadata cannot disguise identical explicit package IDs
        let contradictory = r#"{
            "game": "ets2",
            "gameVersion": "1.62.4.2",
            "items": [
                {"packageId": "example", "workshopId": "42", "mpOptional": true},
                {"packageId": "example", "workshopId": "43", "mpOptional": true}
            ]
        }"#;
        let prev_contra =
            parse_shared_load_order(contradictory, &[], GameId::Ets2, Some("1.62.4.2")).unwrap();
        assert_eq!(prev_contra.convoy_readiness, ConvoyReadiness::NotReady);
        assert_eq!(prev_contra.duplicate_conflicts.len(), 1);
        assert_eq!(prev_contra.duplicate_conflicts[0].rows, vec![1, 2]);
        assert_eq!(prev_contra.identity_conflicts.len(), 2);

        // Single-item contradictory workshopId vs mod_workshop_package.<hex>
        let single_contra = r#"{
            "game": "ets2",
            "gameVersion": "1.62.4.2",
            "items": [
                {"packageId": "mod_workshop_package.000000000000002A", "workshopId": "99", "mpOptional": true}
            ]
        }"#;
        let prev_sc =
            parse_shared_load_order(single_contra, &[], GameId::Ets2, Some("1.62.4.2")).unwrap();
        assert_eq!(prev_sc.convoy_readiness, ConvoyReadiness::NotReady);
        assert_eq!(prev_sc.identity_conflicts.len(), 1);

        // P2-3: Zero-enabled (disabled-only) share MUST NOT receive Convoy Ready
        let disabled_only = r#"{
            "game": "ets2",
            "gameVersion": "1.62.4.2",
            "items": [{"packageId": "example", "enabled": false}]
        }"#;
        let prev_dis =
            parse_shared_load_order(disabled_only, &[], GameId::Ets2, Some("1.62.4.2")).unwrap();
        assert!(!prev_dis.is_empty_pack);
        assert!(prev_dis.has_no_enabled_mods);
        assert_eq!(prev_dis.convoy_readiness, ConvoyReadiness::NotReady);

        // P2-4: Empty profile.sii with active_mods: 0 parses as empty profile_sii (no phantom mods)
        let empty_sii = "SiiNunit\n{\nuser_profile : _nameless.1 {\n profile_name: \"Empty\"\n active_mods: 0\n}\n}\n";
        let prev_sii =
            parse_shared_load_order(empty_sii, &[], GameId::Ets2, Some("1.62.4.2")).unwrap();
        assert_eq!(prev_sii.detected_format, "profile_sii");
        assert!(prev_sii.items.is_empty());
        assert!(prev_sii.is_empty_pack);
        assert_eq!(prev_sii.convoy_readiness, ConvoyReadiness::NotReady);

        // P3-3: Plain-text mod_workshop_package + steam_workshop_id:42 detected as duplicate
        let plain = "mod_workshop_package.000000000000002A\nSteam_Workshop_Id:42\n";
        let prev_plain =
            parse_shared_load_order(plain, &[], GameId::Ets2, Some("1.62.4.2")).unwrap();
        assert_eq!(prev_plain.convoy_readiness, ConvoyReadiness::NotReady);
        assert_eq!(prev_plain.duplicate_conflicts.len(), 1);
        assert_eq!(prev_plain.duplicate_conflicts[0].rows, vec![1, 2]);

        // P1-1: Large duplicate group stays strictly O(N) with a single stored conflict group
        let repeated_items: Vec<String> = (0..2_000)
            .map(|_| r#"{"packageId":"dup_mod","mpOptional":true}"#.to_string())
            .collect();
        let big_json = format!(
            r#"{{"game":"ets2","gameVersion":"1.62.4.2","items":[{}]}}"#,
            repeated_items.join(",")
        );
        let prev_big =
            parse_shared_load_order(&big_json, &[], GameId::Ets2, Some("1.62.4.2")).unwrap();
        assert_eq!(prev_big.convoy_readiness, ConvoyReadiness::NotReady);
        assert_eq!(prev_big.duplicate_conflicts.len(), 1);
        assert_eq!(prev_big.duplicate_conflicts[0].rows.len(), 2_000);
        assert!(prev_big
            .items
            .iter()
            .all(|it| it.duplicate_conflict_group == Some(0)));
        assert_eq!(
            format_conflict_rows_summary(&prev_big.duplicate_conflicts[0].rows, 4),
            "#1, #2, #3, #4 (+1996 more)"
        );

        // Hard item count cap protects against degenerate >MAX_SHARE_ITEMS payloads
        let over_cap_items: Vec<&str> = vec![r#"{"packageId":"x"}"#; MAX_SHARE_ITEMS + 1];
        let over_cap_json = format!(r#"{{"items":[{}]}}"#, over_cap_items.join(","));
        assert!(parse_shared_load_order(&over_cap_json, &[], GameId::Ets2, None).is_err());
    }

    #[test]
    fn numeric_json_workshop_ids_multi_token_text_boundaries_and_export_limits() {
        // P2-2: Numeric JSON workshopId contradiction (99 vs 42)
        let num_mismatch = r#"{
            "game": "ets2",
            "gameVersion": "1.62",
            "items": [
                {"packageId": "mod_workshop_package.000000000000002A", "workshopId": 99, "mpOptional": true}
            ]
        }"#;
        let prev_nm =
            parse_shared_load_order(num_mismatch, &[], GameId::Ets2, Some("1.62")).unwrap();
        assert_eq!(prev_nm.convoy_readiness, ConvoyReadiness::NotReady);
        assert_eq!(prev_nm.identity_conflicts.len(), 1);

        // Negative, fractional, overflow, and boolean workshopId values must be rejected
        for bad_ws in ["-1", "42.5", "99999999999999999999999999", "true"] {
            let j = format!(
                r#"{{"game":"ets2","gameVersion":"1.62","items":[{{"packageId":"mod_workshop_package.000000000000002A","workshopId":{bad_ws},"mpOptional":true}}]}}"#
            );
            let p = parse_shared_load_order(&j, &[], GameId::Ets2, Some("1.62")).unwrap();
            assert_eq!(
                p.convoy_readiness,
                ConvoyReadiness::NotReady,
                "Bad workshopId {bad_ws} must never be Ready"
            );
            assert_eq!(
                p.identity_conflicts.len(),
                1,
                "Bad workshopId {bad_ws} must trigger identity conflict"
            );
        }

        // Valid matching numeric workshopId (42 == 0x2A) succeeds without conflict
        let num_ok = r#"{
            "game": "ets2",
            "gameVersion": "1.62",
            "items": [
                {"packageId": "mod_workshop_package.000000000000002A", "workshopId": 42, "mpOptional": true}
            ]
        }"#;
        let prev_ok = parse_shared_load_order(num_ok, &[], GameId::Ets2, Some("1.62")).unwrap();
        assert!(prev_ok.identity_conflicts.is_empty());
        assert_eq!(prev_ok.convoy_readiness, ConvoyReadiness::Ready);

        // P2-3: Contradictory Workshop tokens on the same plain-text line must be flagged
        for line in [
            "Steam_Workshop_Id:42 https://steamcommunity.com/sharedfiles/filedetails/?id=99",
            "https://steamcommunity.com/sharedfiles/filedetails/?id=42 https://steamcommunity.com/sharedfiles/filedetails/?id=99",
            "Steam_Workshop_Id:42 Steam_Workshop_Id:99",
            "mod_workshop_package.000000000000002A mod_workshop_package.0000000000000063",
        ] {
            let p = parse_shared_load_order(line, &[], GameId::Ets2, Some("1.62")).unwrap();
            assert_eq!(
                p.convoy_readiness,
                ConvoyReadiness::NotReady,
                "Contradictory text line must be NotReady: {line}"
            );
            assert_eq!(
                p.identity_conflicts.len(),
                1,
                "Contradictory text line must emit identity conflict: {line}"
            );
        }

        // P3-4 & R3 P2-1 & P3-1: Malformed overlong, multibyte-UTF8, and missing-left-boundary
        // tokens must NOT panic or resolve into bogus Workshop IDs
        let malformed = concat!(
            "mod_workshop_package.000000000000002AF\n",
            "Steam_Workshop_Id:42abc\n",
            "mod_workshop_package.123456789012345中\n",
            "xsteam_workshop_id:42\n",
            "xmod_workshop_package.000000000000002A\n",
            "xsteamcommunity.com/sharedfiles/filedetails/?id=42\n",
        );
        let prev_mal = parse_shared_load_order(malformed, &[], GameId::Ets2, Some("1.62")).unwrap();
        assert_eq!(prev_mal.items.len(), 6);
        for it in &prev_mal.items {
            assert!(
                it.package_id.is_none() && it.workshop_id.is_none(),
                "Malformed/unbounded token should not resolve: raw={}",
                it.raw
            );
        }

        // R3 P2-3: Many distinct tokens on a single line must resolve in O(K) with bounded summary
        let many_tokens: String = (1..=1_500)
            .map(|i| format!("steam_workshop_id:{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        let prev_many =
            parse_shared_load_order(&many_tokens, &[], GameId::Ets2, Some("1.62")).unwrap();
        assert_eq!(prev_many.convoy_readiness, ConvoyReadiness::NotReady);
        assert_eq!(prev_many.identity_conflicts.len(), 1);
        assert!(prev_many.identity_conflicts[0]
            .reason
            .contains("(+1492 more)"));

        // P3-2: Exporters enforce the same MAX_SHARE_ITEMS cap as importers
        let over_pack = Modpack {
            id: "big".into(),
            game: GameId::Ets2,
            name: "Huge".into(),
            description: String::new(),
            game_version: Some("1.62".into()),
            target_profile_id: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: (0..=MAX_SHARE_ITEMS)
                .map(|i| ModpackItem {
                    package_id: format!("m{i}"),
                    display_name: format!("M {i}"),
                    enabled: true,
                    source: Some(ModSource::Local),
                    workshop_id: None,
                    version: None,
                    note: None,
                })
                .collect(),
        };
        assert!(export_share_code(&over_pack, &HashMap::new()).is_err());
        assert!(export_share_json(&over_pack, &HashMap::new()).is_err());
    }
}
