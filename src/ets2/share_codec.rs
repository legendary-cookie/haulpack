use std::collections::HashMap;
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
    ConvoyReadiness, GameId, ModInfo, Modpack, ShareImportPreview, ShareParsedItem,
};

const MAX_SHARE_DECODE_BYTES: u64 = 2 * 1024 * 1024;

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

fn package_id_to_workshop_id(package_id: &str) -> Option<String> {
    let hex = package_id.strip_prefix("mod_workshop_package.")?;
    if hex.len() != 16 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(hex, 16).ok().map(|n| n.to_string())
}

pub fn export_share_code(
    pack: &Modpack,
    mods_by_id: &HashMap<String, ModInfo>,
) -> Result<String, String> {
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

fn match_mod<'a>(
    all_mods: &'a [ModInfo],
    package_id: Option<&str>,
    workshop_id: Option<&str>,
    display_name: Option<&str>,
    allow_name_fallback: bool,
) -> Option<&'a ModInfo> {
    if let Some(pkg) = package_id {
        if let Some(m) = all_mods
            .iter()
            .find(|m| m.package_id.eq_ignore_ascii_case(pkg))
        {
            return Some(m);
        }
    }
    if let Some(ws) = workshop_id {
        if let Some(m) = all_mods
            .iter()
            .find(|m| m.workshop_id.as_deref() == Some(ws))
        {
            return Some(m);
        }
    }
    if allow_name_fallback {
        if let Some(name) = display_name {
            let norm = name.trim().to_lowercase();
            if !norm.is_empty() {
                if let Some(m) = all_mods
                    .iter()
                    .find(|m| m.display_name.trim().to_lowercase() == norm)
                {
                    return Some(m);
                }
            }
        }
    }
    None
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

pub(crate) fn recompute_preview_readiness(
    preview: &mut ShareImportPreview,
    current_game: GameId,
    current_game_version: Option<&str>,
) {
    let mut missing_required = 0usize;
    let mut mismatch_count = 0usize;
    let mut unverified_count = 0usize;

    for it in &preview.items {
        if !it.enabled || it.mp_optional == Some(true) {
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

    preview.unverified_count = unverified_count;
    preview.game_version_mismatch = game_version_mismatch;
    preview.game_mismatch = game_mismatch;
    preview.convoy_readiness =
        if missing_required > 0 || mismatch_count > 0 || game_version_mismatch || game_mismatch {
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
    };
    recompute_preview_readiness(&mut preview, current_game, current_game_version);
    preview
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

        let items = payload
            .m
            .into_iter()
            .map(|entry| {
                let ws_id = entry.w.or_else(|| package_id_to_workshop_id(&entry.p));
                let matched = match_mod(
                    all_mods,
                    Some(&entry.p),
                    ws_id.as_deref(),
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
                ShareParsedItem {
                    raw: format!("{}|{}", entry.p, entry.d),
                    package_id: Some(matched.map(|m| m.package_id.clone()).unwrap_or(entry.p)),
                    display_name: matched.map(|m| m.display_name.clone()).unwrap_or(entry.d),
                    workshop_url: ws_id.as_ref().map(|id| {
                        format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}")
                    }),
                    workshop_id: ws_id,
                    enabled,
                    status: if matched.is_some() {
                        "matched".into()
                    } else {
                        "missing".into()
                    },
                    matched_mod: matched.cloned(),
                    expected_version: entry.v,
                    version_mismatch,
                    expected_fingerprint: entry.f,
                    fingerprint_mismatch,
                    unverified,
                    mp_optional: effective_optional,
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
                let items = raw_items
                    .iter()
                    .map(|entry| {
                        let pkg = entry
                            .get("packageId")
                            .or_else(|| entry.get("p"))
                            .and_then(|v| v.as_str())
                            .map(str::to_string);
                        let name = entry
                            .get("displayName")
                            .or_else(|| entry.get("name"))
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
                            .or_else(|| pkg.clone())
                            .unwrap_or_else(|| "Unknown Mod".into());
                        let ws_id = entry
                            .get("workshopId")
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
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
                        let allow_name_fallback = pkg.is_none() && ws_id.is_none();
                        let matched = match_mod(
                            all_mods,
                            pkg.as_deref(),
                            ws_id.as_deref(),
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
                        ShareParsedItem {
                            raw: entry.to_string(),
                            package_id: matched.map(|m| m.package_id.clone()).or(pkg),
                            display_name: matched.map(|m| m.display_name.clone()).unwrap_or(name),
                            workshop_url: ws_id.as_ref().map(|id| {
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
                            matched_mod: matched.cloned(),
                            expected_version,
                            version_mismatch,
                            expected_fingerprint,
                            fingerprint_mismatch,
                            unverified,
                            mp_optional: effective_optional,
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

    if trimmed.contains("active_mods[") {
        let parsed = parse_profile_sii(trimmed);
        let items = parsed
            .active_mods
            .into_iter()
            .map(|entry| {
                let ws_id = package_id_to_workshop_id(&entry.package_id);
                let matched = match_mod(
                    all_mods,
                    Some(&entry.package_id),
                    ws_id.as_deref(),
                    Some(&entry.display_name),
                    false,
                );
                let (version_mismatch, fingerprint_mismatch, unverified) =
                    evaluate_item_verification(matched, None, None, true, None);
                ShareParsedItem {
                    raw: format!("{}|{}", entry.package_id, entry.display_name),
                    package_id: Some(
                        matched
                            .map(|m| m.package_id.clone())
                            .unwrap_or(entry.package_id),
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
                    matched_mod: matched.cloned(),
                    expected_version: None,
                    version_mismatch,
                    expected_fingerprint: None,
                    fingerprint_mismatch,
                    unverified,
                    mp_optional: None,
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

        let ws_id_from_url = line
            .split("steamcommunity.com/sharedfiles/filedetails/?id=")
            .nth(1)
            .map(|s| {
                s.chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty());

        let pkg_from_line = line
            .split("mod_workshop_package.")
            .nth(1)
            .map(|s| s.chars().take(16).collect::<String>())
            .filter(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(|h| format!("mod_workshop_package.{}", h.to_uppercase()));

        let ws_id =
            ws_id_from_url.or_else(|| pkg_from_line.as_deref().and_then(package_id_to_workshop_id));
        let package_id =
            pkg_from_line.or_else(|| ws_id.as_deref().and_then(workshop_id_to_package_id));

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

        let matched = match_mod(
            all_mods,
            package_id.as_deref(),
            ws_id.as_deref(),
            Some(&cleaned),
            package_id.is_none() && ws_id.is_none(),
        );
        let (version_mismatch, fingerprint_mismatch, unverified) =
            evaluate_item_verification(matched, None, None, enabled, None);

        items.push(ShareParsedItem {
            raw: line.to_string(),
            package_id: matched.map(|m| m.package_id.clone()).or(package_id.clone()),
            display_name: matched.map(|m| m.display_name.clone()).unwrap_or_else(|| {
                if cleaned.is_empty() {
                    package_id.unwrap_or_else(|| "Unknown Mod".into())
                } else {
                    cleaned
                }
            }),
            workshop_url: ws_id
                .as_ref()
                .map(|id| format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}")),
            workshop_id: ws_id,
            enabled,
            status: if matched.is_some() {
                "matched".into()
            } else {
                "missing".into()
            },
            matched_mod: matched.cloned(),
            expected_version: None,
            version_mismatch,
            expected_fingerprint: None,
            fingerprint_mismatch,
            unverified,
            mp_optional: None,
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
}
